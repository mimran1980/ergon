//! Build warnings for a schema that is valid but gives wrong numbers: an
//! optional composite that cannot say "absent", and a new field in front of an
//! older one.

use std::error::Error;
use std::path::Path;

use ergo_sbe::{GenerationConfig, SchemaSource, generate};

/// `body` as the only message, `Trade`, with the types the cases need.
fn schema(body: &str) -> String {
    format!(
        r#"<messageSchema package="t" id="1" version="3">
<types>
  <composite name="messageHeader">
    <type name="blockLength" primitiveType="uint16"/>
    <type name="templateId" primitiveType="uint16"/>
    <type name="schemaId" primitiveType="uint16"/>
    <type name="version" primitiveType="uint16"/>
  </composite>
  <composite name="groupSizeEncoding">
    <type name="blockLength" primitiveType="uint16"/>
    <type name="numInGroup" primitiveType="uint16"/>
  </composite>
  <composite name="Decimal">
    <type name="mantissa" primitiveType="int64"/>
    <type name="exponent" primitiveType="int8"/>
  </composite>
  <composite name="NullableDecimal">
    <type name="mantissa" primitiveType="int64" presence="optional"/>
    <type name="exponent" primitiveType="int8"/>
  </composite>
  <composite name="Outer"><ref name="inner" type="NullableDecimal"/></composite>
  <enum name="Unit" encodingType="uint8" presence="optional">
    <validValue name="Lot">1</validValue>
  </enum>
  <composite name="Size">
    <type name="count" primitiveType="uint32"/>
    <ref name="unit" type="Unit"/>
  </composite>
  <type name="Version" primitiveType="uint8" presence="constant">3</type>
  <type name="VenueId" primitiveType="uint64" sinceVersion="2"/>
  <composite name="Text"><type name="length" primitiveType="uint16"/><type name="varData" primitiveType="uint8" length="0"/></composite>
</types>
<message name="Trade" id="1">
{body}
</message>
</messageSchema>"#
    )
}

fn warnings(body: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let xml = schema(body);
    let set = generate(SchemaSource::xml(&xml), GenerationConfig::new("t"))?;
    Ok(set.warnings().to_vec())
}

/// The names each warning puts in backticks, in order.
fn names(warnings: &[String]) -> Vec<Vec<&str>> {
    warnings
        .iter()
        .map(|w| w.split('`').skip(1).step_by(2).collect())
        .collect()
}

#[test]
fn an_optional_composite_that_cannot_be_null_is_reported() -> Result<(), Box<dyn Error>> {
    let found = warnings(
        r#"<field name="price" id="1" type="Decimal"/>
<field name="stopPrice" id="2" type="Decimal" presence="optional"/>
<group name="legs" id="3"><field name="stop" id="4" type="Decimal" presence="optional"/></group>"#,
    )?;
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(found[0].starts_with("<xml>:35:1: "), "{found:#?}");
    for (warning, field) in found.iter().zip(["`Trade.stopPrice`", "`Trade.legs.stop`"]) {
        for says in [field, "`Decimal`", "zeros", r#"presence="optional""#] {
            assert!(warning.contains(says), "{says} missing in {warning}");
        }
        // Cargo shows one line of a build script's warning.
        assert!(!warning.contains('\n'), "{warning}");
    }
    Ok(())
}

#[test]
fn an_optional_composite_with_an_optional_member_is_not_reported() -> Result<(), Box<dyn Error>> {
    for ty in ["NullableDecimal", "Outer", "Size"] {
        let field = format!(r#"<field name="stop" id="1" type="{ty}" presence="optional"/>"#);
        let found = warnings(&field)?;
        assert!(found.is_empty(), "{ty}: {found:#?}");
    }
    Ok(())
}

#[test]
fn a_new_field_before_an_older_one_is_reported() -> Result<(), Box<dyn Error>> {
    // One warning for the block: moving `venue` puts `price` and `qty` right.
    let found = warnings(
        r#"<field name="id" id="1" type="uint64"/>
<field name="venue" id="2" type="uint64" sinceVersion="2"/>
<field name="price" id="3" type="uint64"/>
<field name="qty" id="4" type="uint64"/>
<group name="legs" id="5">
<field name="side" id="6" type="uint8" sinceVersion="3"/>
<field name="qty" id="7" type="uint32" sinceVersion="1"/>
</group>"#,
    )?;
    let expected = [
        ["Trade.venue", "Trade.price"],
        ["Trade.legs.side", "Trade.legs.qty"],
    ];
    assert_eq!(names(&found), expected, "{found:#?}");
    assert!(found[0].starts_with("<xml>:36:1: "), "{found:#?}");
    assert!(found[0].contains("version 2"), "{found:#?}");
    assert!(found[0].contains("version 0"), "{found:#?}");
    Ok(())
}

/// The schema language puts every group before the text, so this slip is easy: a
/// program with the older schema takes the new group for the text.
#[test]
fn a_new_group_before_the_text_is_reported() -> Result<(), Box<dyn Error>> {
    let found = warnings(
        r#"<field name="id" id="1" type="uint64"/>
<field name="venue" id="2" type="uint64" sinceVersion="1"/>
<group name="legs" id="3"><field name="qty" id="4" type="uint32"/></group>
<group name="fees" id="5" sinceVersion="2"><field name="fee" id="6" type="uint32"/></group>
<data name="symbol" id="7" type="Text"/>
<data name="note" id="8" type="Text" sinceVersion="2"/>"#,
    )?;
    assert_eq!(
        names(&found),
        [["Trade.fees", "Trade.symbol"]],
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn a_new_field_that_moves_nothing_is_not_reported() -> Result<(), Box<dyn Error>> {
    let cases = [
        (
            "new fields last",
            r#"<field name="id" id="1" type="uint64"/>
<field name="venue" id="2" type="uint64" sinceVersion="1"/>
<field name="fee" id="3" type="uint64" sinceVersion="2"/>
<group name="legs" id="4"><field name="qty" id="5" type="uint32"/></group>"#,
        ),
        (
            "a new field in space the schema had reserved, and a field after it",
            r#"<field name="id" id="1" type="uint64"/>
<field name="venue" id="2" type="uint32" sinceVersion="2"/>
<field name="price" id="3" type="uint64" offset="12"/>
<field name="qty" id="4" type="uint64"/>"#,
        ),
        (
            "a new constant takes no space",
            r#"<field name="id" id="1" type="uint64"/>
<field name="layout" id="2" type="Version" sinceVersion="2"/>
<field name="price" id="3" type="uint64"/>"#,
        ),
        (
            "no program with an older schema has any of the group",
            r#"<field name="id" id="1" type="uint64"/>
<group name="legs" id="2" sinceVersion="2">
<field name="venue" id="3" type="VenueId"/>
<field name="price" id="4" type="uint64"/>
</group>"#,
        ),
    ];
    for (what, body) in cases {
        let found = warnings(body)?;
        assert!(found.is_empty(), "{what}: {found:#?}");
    }
    Ok(())
}

/// An entry does not say how long it is. A program with the older schema steps
/// over what it knows of one and reads a new group or text as the next entry.
#[test]
fn a_new_group_or_text_inside_an_older_group_is_reported() -> Result<(), Box<dyn Error>> {
    let found = warnings(
        r#"<field name="id" id="1" type="uint64"/>
<group name="fills" id="2"><field name="qty" id="3" type="uint32"/>
  <group name="parts" id="4" sinceVersion="1"><field name="part" id="5" type="uint32"/></group>
</group>
<group name="levels" id="6"><field name="price" id="7" type="uint64"/>
  <group name="orders" id="8"><field name="order" id="9" type="uint64"/>
    <data name="owner" id="10" type="Text"/>
    <data name="note" id="11" type="Text" sinceVersion="2"/>
  </group>
</group>
<group name="fees" id="12" sinceVersion="2"><field name="fee" id="13" type="uint32"/>
  <data name="code" id="14" type="Text"/>
  <data name="why" id="15" type="Text" sinceVersion="2"/>
</group>"#,
    )?;
    let expected = [
        ["Trade.fills.parts", "Trade.fills"],
        ["Trade.levels.orders.note", "Trade.levels.orders"],
    ];
    assert_eq!(names(&found), expected, "{found:#?}");
    Ok(())
}

/// `message` after the composites `Inner`, which got a member in version 1, and
/// `Instrument`, which holds one.
fn grown(message: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let composites = r#"<composite name="Inner">
  <type name="id" primitiveType="uint32"/>
  <type name="segment" primitiveType="uint16" sinceVersion="1"/>
</composite>
<composite name="Instrument"><ref name="inner" type="Inner"/></composite>
<composite name="Middle">
  <type name="late" primitiveType="uint16" sinceVersion="1"/>
  <type name="early" primitiveType="uint32"/>
</composite>
</types>"#;
    let xml = schema(message).replace("</types>", composites);
    let set = generate(SchemaSource::xml(&xml), GenerationConfig::new("t"))?;
    Ok(set.warnings().to_vec())
}

#[test]
fn a_composite_that_grew_before_an_older_field_is_reported() -> Result<(), Box<dyn Error>> {
    // Once for the member, whatever fields and messages use its composite.
    let found = grown(
        r#"<field name="instrument" id="1" type="Instrument"/>
<field name="qty" id="2" type="uint32"/>
<field name="other" id="3" type="Instrument"/>
<field name="price" id="4" type="uint64"/>
<group name="legs" id="5"><field name="middle" id="6" type="Middle"/></group>"#,
    )?;
    let expected = [
        ["Trade.instrument.inner.segment", "Trade.qty"],
        ["Trade.legs.middle.late", "Trade.legs.middle.early"],
    ];
    assert_eq!(names(&found), expected, "{found:#?}");
    // The place of the member, which is what to change.
    assert!(found[0].starts_with("<xml>:34:3: "), "{found:#?}");
    Ok(())
}

/// A new field that is a composite is a new field: nothing in the composite grew,
/// and each such field is reported.
#[test]
fn a_new_composite_field_before_an_older_one_is_reported() -> Result<(), Box<dyn Error>> {
    let found = warnings(
        r#"<field name="fee" id="1" type="Decimal" sinceVersion="2"/>
<field name="price" id="2" type="Decimal"/>
<field name="tax" id="3" type="Decimal" sinceVersion="3"/>
<field name="qty" id="4" type="uint32"/>"#,
    )?;
    let expected = [["Trade.fee", "Trade.price"], ["Trade.tax", "Trade.qty"]];
    assert_eq!(names(&found), expected, "{found:#?}");
    for warning in &found {
        assert!(warning.contains("put new fields last"), "{warning}");
    }
    Ok(())
}

/// The `<ref>` is what is new, not the composite it names: each one is reported,
/// at its own place.
#[test]
fn a_new_ref_to_a_composite_is_reported_at_the_ref() -> Result<(), Box<dyn Error>> {
    let composites = r#"<composite name="Venue"><type name="code" primitiveType="uint16"/></composite>
<composite name="Bid"><type name="id" primitiveType="uint32"/>
  <ref name="bidVenue" type="Venue" sinceVersion="1"/></composite>
<composite name="Ask"><type name="id" primitiveType="uint32"/>
  <ref name="askVenue" type="Venue" sinceVersion="1"/></composite>
</types>"#;
    let message = r#"<field name="bid" id="1" type="Bid"/>
<field name="qty" id="2" type="uint32"/>
<field name="ask" id="3" type="Ask"/>
<field name="fee" id="4" type="uint32"/>"#;
    let xml = schema(message).replace("</types>", composites);
    let set = generate(SchemaSource::xml(&xml), GenerationConfig::new("t"))?;
    let found = set.warnings();
    let expected = [
        ["Trade.bid.bidVenue.code", "Trade.qty"],
        ["Trade.ask.askVenue.code", "Trade.fee"],
    ];
    assert_eq!(names(found), expected, "{found:#?}");
    for (warning, name) in found.iter().zip(["bidVenue", "askVenue"]) {
        let at = xml
            .lines()
            .position(|line| line.contains(name))
            .ok_or(name)?;
        let place = format!("<xml>:{}:3: ", at + 1);
        assert!(warning.starts_with(&place), "{place} {warning}");
    }
    Ok(())
}

/// Nothing moves, but the block of an older message ends before the new member.
#[test]
fn a_composite_that_grew_at_the_end_of_a_block_is_reported() -> Result<(), Box<dyn Error>> {
    let cases = [
        (
            r#"<field name="qty" id="1" type="uint32"/>
<field name="instrument" id="2" type="Instrument"/>"#,
            ["Trade.instrument.inner.segment", "Trade.instrument"],
        ),
        // The older message does not have the venue either.
        (
            r#"<field name="instrument" id="1" type="Instrument"/>
<field name="venue" id="2" type="uint16" sinceVersion="1"/>"#,
            ["Trade.instrument.inner.segment", "Trade.instrument"],
        ),
        (
            r#"<group name="legs" id="1"><field name="instrument" id="2" type="Instrument"/></group>"#,
            [
                "Trade.legs.instrument.inner.segment",
                "Trade.legs.instrument",
            ],
        ),
        // No room in the length, so it was raised for the new member.
        (
            r#"</message><message name="Quote" id="2" blockLength="6">
<field name="instrument" id="1" type="Instrument"/>"#,
            ["Quote.instrument.inner.segment", "Quote.instrument"],
        ),
    ];
    for (message, expected) in cases {
        let found = grown(message)?;
        assert_eq!(names(&found), [expected], "{found:#?}");
        assert!(found[0].starts_with("<xml>:34:3: "), "{found:#?}");
        assert!(found[0].contains("older messages"), "{found:#?}");
    }
    Ok(())
}

#[test]
fn a_composite_that_grew_and_moves_nothing_is_not_reported() -> Result<(), Box<dyn Error>> {
    let cases = [
        (
            "the message has room at its end",
            r#"</message><message name="Quote" id="2" blockLength="16">
<field name="instrument" id="1" type="Instrument"/>"#,
        ),
        (
            "the group's entries have room at their end",
            r#"<group name="legs" id="1" blockLength="16"><field name="instrument" id="2" type="Instrument"/></group>"#,
        ),
        (
            "the next field has an offset of its own",
            r#"<field name="instrument" id="1" type="Instrument"/>
<field name="qty" id="2" type="uint32" offset="8"/>"#,
        ),
        (
            "a field as new as the member",
            r#"<field name="instrument" id="1" type="Instrument" sinceVersion="1"/>
<field name="qty" id="2" type="uint32" sinceVersion="1"/>"#,
        ),
    ];
    for (what, message) in cases {
        let found = grown(message)?;
        assert!(found.is_empty(), "{what}: {found:#?}");
    }
    Ok(())
}

/// Nobody can change an exchange's schema, so a wrong warning there never goes.
#[test]
fn exchange_schemas_have_no_warning() -> Result<(), Box<dyn Error>> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/schemas");
    for file in [
        "binance_spot_3_5.xml",
        "cme_templates_FixBinary.xml",
        "ilinkbinary.xml",
    ] {
        let source = SchemaSource::file(folder.join(file));
        let set = generate(source, GenerationConfig::new("t"))?;
        assert!(set.warnings().is_empty(), "{:#?}", set.warnings());
    }
    Ok(())
}
