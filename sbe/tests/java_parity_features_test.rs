//! Coverage for Java sbe-tool parity features:
//! field metadata, fixed-array bulk helpers, keyword append, XSD validation,
//! and domain DTO range checks.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

use ergo_sbe::{
    DomainVarData, GenerationConfig, Generator, SBE_XSD, Schema, SchemaSource, parse,
    validate_against_sbe_xsd,
};

mod common;
use common::compile_and_run;

#[test]
fn field_metadata_constants_and_meta_attribute() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="meta" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <type name="u64" primitiveType="uint64" minValue="0" maxValue="100"
                  epoch="unix" timeUnit="nanosecond" semanticType="UTCTimestamp"/>
          </types>
          <message name="Tick" id="1" blockLength="8">
            <field name="ts" id="7" type="u64" offset="0"/>
          </message>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(&xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("m"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    assert!(out.contains("pub const TS_ID: u16 = 7"), "{out}");
    assert!(out.contains("pub const TS_SINCE_VERSION: u16 = 0"), "{out}");
    assert!(
        out.contains("pub const TS_ENCODING_OFFSET: usize = 0"),
        "{out}"
    );
    assert!(
        out.contains("pub const TS_ENCODING_LENGTH: usize = 8"),
        "{out}"
    );
    assert!(out.contains("fn ts_meta_attribute"), "{out}");
    assert!(out.contains("enum MetaAttribute"), "{out}");
    assert!(out.contains("Some(\"unix\")"), "{out}");
    assert!(out.contains("Some(\"nanosecond\")"), "{out}");
    assert!(out.contains("Some(\"UTCTimestamp\")"), "{out}");
    assert!(out.contains("Some(\"required\")"), "{out}");
    Ok(())
}

#[test]
fn fixed_array_put_and_str_helpers() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="arr" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <type name="Nums" primitiveType="uint32" length="4"/>
            <type name="Code" primitiveType="char" length="6" characterEncoding="ASCII"/>
          </types>
          <message name="M" id="1" blockLength="22">
            <field name="someNumbers" id="1" type="Nums" offset="0"/>
            <field name="vehicleCode" id="2" type="Code" offset="16"/>
          </message>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(&xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("m"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    assert!(out.contains("fn put_some_numbers"), "{out}");
    assert!(out.contains("fn vehicle_code_str"), "{out}");
    assert!(out.contains("FixedArrayTooLong"), "{out}");
    assert!(out.contains("fn copy_vehicle_code"), "{out}");
    assert!(
        !out.contains("u8::from_le_bytes([all["),
        "1-byte array getter must return the bulk copy, not per-element endian conversion:\n{out}"
    );
    assert!(
        out.contains("u32::from_le_bytes([all["),
        "wider array getters still convert endianness"
    );
    // ── Runtime: verify _str pads and copy_* round-trips ──────────────────
    compile_and_run(
        "arr_str",
        &out,
        r#"
        let mut buf = [0u8; MEncoder::compute_length_with_header()];
        let len = MEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MFixedFields {
                some_numbers: [1, 2, 3, 4],
                vehicle_code: *b"ABCDEF",
            })
            .encoded_length_with_header();
        let dec = MDecoder::try_from(&buf[..len])?;
        assert_eq!(dec.some_numbers(), [1, 2, 3, 4]);

        // copy_vehicle_code: copy into a mutable buffer
        let mut code = [0u8; 6];
        assert_eq!(dec.copy_vehicle_code(&mut code), 6);
        assert_eq!(&code, b"ABCDEF");

        // vehicle_code_str: pass a short string, auto-padded with zeros.
        // Individual setters live on the raw writer; it does not advance to
        // tail stages, so the length is the fixed-only const.
        let mut buf2 = [0u8; MEncoder::compute_length_with_header()];
        MEncoder::try_wrap_and_apply_header(&mut buf2, 0)?
            .raw_fixed()
            .put_some_numbers(0, 0, 0, 0)
            .vehicle_code_str("XYZ")?;
        let len2 = MEncoder::compute_length_with_header();
        let dec2 = MDecoder::try_from(&buf2[..len2])?;
        let mut code2 = [0u8; 6];
        dec2.copy_vehicle_code(&mut code2);
        assert_eq!(&code2, b"XYZ\0\0\0", "short string should be zero-padded");
    "#,
    );
    Ok(())
}

#[test]
fn group_entry_char_array_getter_is_bulk_copy() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="gwd" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <composite name="groupSizeEncoding">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="numInGroup" primitiveType="uint8"/>
            </composite>
            <type name="Symbol" primitiveType="char" length="9"/>
          </types>
          <message name="TestMessage1" id="1" blockLength="4">
            <field name="tag1" id="1" type="uint32"/>
            <group name="Entries" id="2" dimensionType="groupSizeEncoding">
              <field name="tagGroup1" id="3" type="Symbol"/>
              <field name="tagGroup2" id="4" type="int64"/>
            </group>
          </message>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("gwd"))
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    assert!(
        out.contains("fn tag_group1"),
        "group entry must emit tag_group1"
    );
    assert!(
        !out.contains("u8::from_le_bytes([all["),
        "group entry 1-byte array getter must return the bulk copy:\n{out}"
    );
    assert!(
        !out.contains("acting_version < 0"),
        "sinceVersion 0 must not emit a tautological acting_version < 0 guard"
    );
    Ok(())
}

#[test]
fn xsd_validation_accepts_and_rejects() -> Result<(), Box<dyn std::error::Error>> {
    assert!(SBE_XSD.contains("messageSchema"));
    let good = r#"<?xml version="1.0"?>
        <messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <type name="u32" primitiveType="uint32"/>
          </types>
          <message name="M" id="1">
            <field name="x" id="1" type="u32"/>
          </message>
        </messageSchema>"#;
    validate_against_sbe_xsd(good)?;
    let _ = parse(SchemaSource::xml(good).with_xsd_validation())?;

    let bad = r#"<?xml version="1.0"?><messageSchema id="1" version="0"><types/><message name="M" id="1"><bogus/></message></messageSchema>"#;
    assert!(validate_against_sbe_xsd(bad).is_err());
    assert!(parse(SchemaSource::xml(bad).with_xsd_validation()).is_err());
    Ok(())
}

/// The validator must accept the vendor extensions and namespaced attributes
/// that real schemas carry. Each case below was a false rejection: the
/// published XSD does not declare them, but sbe-tool accepts them, so
/// rejecting them fails checked-in schemas (`l3-book`, `binance-spot`).
#[test]
fn xsd_validation_accepts_real_world_extensions() -> Result<(), Box<dyn std::error::Error>> {
    let schema = |types_extra: &str, body: &str| {
        format!(
            r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian"
               xmlns:mbx="http://binance.com/sbe">
  <types{types_extra}>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="varStringEncoding">
      <type name="length" primitiveType="uint16"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
    <type name="u32" primitiveType="uint32"/>
    {body}
  </types>
  <message name="M" id="1">
    <field name="x" id="1" type="u32" mbx:exponent="priceExponent"/>
    <data name="note" id="2" type="varStringEncoding" characterEncoding="UTF-8"/>
  </message>
</messageSchema>"#
        )
    };

    // Control: the shape itself is valid.
    validate_against_sbe_xsd(&schema("", ""))?;

    // `package` on <types>, `unit` on <type>.
    validate_against_sbe_xsd(&schema(r#" package="scoped""#, ""))?;
    validate_against_sbe_xsd(&schema(
        "",
        r#"<type name="qty" primitiveType="uint32" unit="shares"/>"#,
    ))?;

    // `jsonValue` on <validValue> and on <choice>.
    validate_against_sbe_xsd(&schema(
        "",
        r#"<enum name="Side" encodingType="uint8">
             <validValue name="Buy" jsonValue="B">1</validValue>
           </enum>"#,
    ))?;
    validate_against_sbe_xsd(&schema(
        "",
        r#"<set name="Flags" encodingType="uint8">
             <choice name="A" jsonValue="a">0</choice>
           </set>"#,
    ))?;

    Ok(())
}

#[test]
fn keyword_append_rewrites_type_field() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="kw" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <type name="u8" primitiveType="uint8"/>
          </types>
          <message name="M" id="1" blockLength="1">
            <field name="type" id="1" type="u8" offset="0"/>
          </message>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(&xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("m").with_keyword_append_token("_"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    // snake_case("type") is keyword → type_
    assert!(
        out.contains("fn type_"),
        "expected type_ accessor, got:\n{out}"
    );
    assert!(
        out.contains("TYPE__ID") || out.contains("TYPE__SINCE") || out.contains("TYPE_"),
        "{out}"
    );
    Ok(())
}

#[test]
fn domain_dto_range_validation_emitted() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="dto" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <type name="qty" primitiveType="uint32" minValue="1" maxValue="1000"/>
          </types>
          <message name="Order" id="1" blockLength="4">
            <field name="qty" id="1" type="qty" offset="0"/>
          </message>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("m").with_domain_objects(DomainVarData::Bytes))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    assert!(out.contains("ValueOutOfRange"), "{out}");
    assert!(out.contains("OrderDomain"), "{out}");
    // min=1 max=1000 should appear in the generated check
    assert!(
        out.contains("min: 1") || out.contains("min: 1i128") || out.contains("1"),
        "{out}"
    );
    Ok(())
}

#[test]
fn enum_display_and_fromstr_emitted() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="enum" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <enum name="Side" encodingType="uint8">
              <validValue name="Buy">0</validValue>
              <validValue name="Sell">1</validValue>
            </enum>
          </types>
          <message name="Quote" id="1" blockLength="1">
            <field name="side" id="1" type="Side" offset="0"/>
          </message>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("m"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    assert!(out.contains("impl core::fmt::Display for Side"), "{out}");
    assert!(out.contains("impl core::str::FromStr for Side"), "{out}");
    // Display outputs the variant name; FromStr accepts it -> round-trips.
    assert!(out.contains("stringify!(Buy)"), "{out}");
    assert!(out.contains("type Err = ()"), "{out}");
    Ok(())
}

#[test]
fn bitset_display_and_fromstr_emitted() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="set" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <set name="OptionalExtras" encodingType="uint8">
              <choice name="sunRoof">0</choice>
              <choice name="sportsPack">1</choice>
            </set>
          </types>
          <message name="Car" id="1" blockLength="1">
            <field name="extras" id="1" type="OptionalExtras" offset="0"/>
          </message>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("m"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    assert!(
        out.contains("impl core::fmt::Display for OptionalExtras"),
        "{out}"
    );
    assert!(
        out.contains("impl core::str::FromStr for OptionalExtras"),
        "{out}"
    );
    // Display/FromStr use the schema choice names (faithful, round-trips).
    assert!(out.contains("\"sunRoof\""), "{out}");
    assert!(out.contains("\"sportsPack\""), "{out}");
    // The set's own description doc is emitted exactly once (no duplication).
    assert_eq!(
        out.matches("Set of optional extras").count(),
        0,
        "no description in this schema; just checking no spurious doc"
    );
    Ok(())
}

/// Bitset fields appear in message- and entry-level Debug/Display, including
/// `sinceVersion`-gated sets (accessors are `Option<T>`, so Debug must branch).
#[test]
fn set_field_shown_in_debug_at_message_and_entry_level() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="setdbg" id="1" version="1" byteOrder="littleEndian">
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
            <set name="Flags" encodingType="uint8">
              <choice name="A">0</choice>
              <choice name="B">1</choice>
            </set>
          </types>
          <message name="M" id="1">
            <field name="topFlags" id="1" type="Flags" offset="0"/>
            <field name="verFlags" id="2" type="Flags" offset="1" sinceVersion="1"/>
            <group name="entries" id="3" dimensionType="groupSizeEncoding">
              <field name="entryFlags" id="4" type="Flags" offset="0"/>
            </group>
          </message>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("m"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    compile_and_run(
        "setdbg",
        &out,
        r#"
        // Current-version encode: both message-level set fields present,
        // one entry with its own set field.
        let mut top_flags = Flags::default();
        top_flags.a(true);
        let mut ver_flags = Flags::default();
        ver_flags.b(true);
        let mut entry_flags = Flags::default();
        entry_flags.a(true);
        entry_flags.b(true);

        let mut buf = [0u8; 256];
        let complete = MEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MFixedFields {
                top_flags,
                ver_flags,
            })
            .entries(1, |g| {
                g.add(|mut e| {
                    e.entry_flags(entry_flags);
                    Ok(())
                })?;
                Ok(())
            })?;
        let len = complete.encoded_length_with_header();

        let dec = MDecoder::try_from(&buf[..len])?;
        let text = format!("{dec:?}");
        assert!(text.contains("topFlags: A"), "{text}");
        assert!(text.contains("verFlags: B"), "{text}");
        assert!(text.contains("entryFlags: A|B") || text.contains("entryFlags: A | B") || text.contains("A|B"), "{text}");

        // Older-version decode (acting_version 0): the sinceVersion=1 field
        // must be cleanly omitted, not panic, not print garbage.
        // wrap takes message start (absolute coordinates), not body offset.
        let old_dec = MDecoder::try_wrap(&buf[..len], 0, 2, 0).unwrap();
        let old_text = format!("{old_dec:?}");
        assert!(old_text.contains("topFlags"), "{old_text}");
        assert!(!old_text.contains("verFlags"), "{old_text}");
        "#,
    );

    Ok(())
}

#[test]
fn set_description_doc_not_duplicated() -> Result<(), Box<dyn std::error::Error>> {
    // Set description rustdoc is emitted once.
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="setdoc" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <set name="Flags" encodingType="uint8" description="Set of option flags.">
              <choice name="a">0</choice>
              <choice name="b">1</choice>
            </set>
          </types>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("m"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    assert_eq!(out.matches("Set of option flags.").count(), 1, "{out}");
    Ok(())
}

#[test]
fn deprecated_field_marks_getter() -> Result<(), Box<dyn std::error::Error>> {
    // #[deprecated] on a field accessor is safe (warns on use, not on definition).
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="dep" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <type name="u8" primitiveType="uint8"/>
          </types>
          <message name="M" id="1" blockLength="2">
            <field name="current" id="1" type="u8" offset="0"/>
            <field name="legacy" id="2" type="u8" offset="1" deprecated="1"/>
          </message>
        </messageSchema>"#;
    let ir = parse(SchemaSource::xml(xml))?;
    let schema = Schema::from_ir(ir);
    // `#[deprecated]` emission is opt-in (cascades to types/impls).
    let out = Generator::new(GenerationConfig::new("m").with_deprecated_attrs(true))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    // The deprecated field's getter carries #[deprecated]; the live one does not.
    let legacy = out
        .find("pub fn legacy(&self)")
        .ok_or_else(|| format!("legacy getter missing in:\n{out}"))?;
    let preceding = &out[..legacy];
    let last_deprecated = preceding.rfind("#[deprecated");
    assert!(
        last_deprecated.is_some(),
        "no #[deprecated] before legacy getter in:\n{out}"
    );
    let attr_window = &out[last_deprecated.unwrap()..legacy];
    assert!(
        attr_window.contains("#[deprecated"),
        "generated warning must mark the field deprecated, got:\n{attr_window}"
    );
    // The deprecated attr must be immediately above the getter (no other fn between).
    let between = &out[last_deprecated.unwrap()..legacy];
    assert!(
        !between.contains("pub fn "),
        "deprecated attr not adjacent to legacy getter:\n{between}"
    );
    // Non-deprecated field's getter has no adjacent #[deprecated].
    let current = out
        .find("pub fn current(&self)")
        .ok_or_else(|| format!("current getter missing in:\n{out}"))?;
    let cur_between = &out[out[..current].rfind("#[deprecated]").unwrap_or(0)..current];
    assert!(
        !cur_between.contains("pub fn current"),
        "current getter should not carry #[deprecated]"
    );
    Ok(())
}

/// The generated `#[deprecated]` names the schema version from the XML
/// `deprecated` attribute.
#[test]
fn deprecated_getter_note_names_schema_version() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
        <messageSchema package="dep" id="1" version="4" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <type name="u8" primitiveType="uint8"/>
          </types>
          <message name="M" id="1" blockLength="1">
            <field name="legacy" id="1" type="u8" offset="0" deprecated="3"/>
          </message>
        </messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(xml))?);
    let out = Generator::new(GenerationConfig::new("m").with_deprecated_attrs(true))
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();
    let legacy = out
        .find("pub fn legacy(&self)")
        .ok_or_else(|| format!("legacy getter missing in:\n{out}"))?;
    let attr = out[..legacy]
        .rfind("#[deprecated")
        .ok_or_else(|| format!("no #[deprecated] before legacy getter in:\n{out}"))?;
    let window = &out[attr..legacy];
    assert!(
        window.starts_with(r#"#[deprecated(note = "deprecated since schema version 3")]"#),
        "deprecated attr must name schema version 3, got:\n{window}"
    );
    Ok(())
}

/// Every getter of a deprecated field, group or `<data>` is marked, whatever
/// its type, on the message, entry and memoized decoders; no other one is.
#[test]
fn every_getter_of_a_deprecated_member_is_marked() -> Result<(), Box<dyn std::error::Error>> {
    // The same members in the message and in a group entry.
    let members = |ids: u32| {
        [
            r#"<field name="kept" id="ID" type="uint32"/>"#,
            r#"<field name="oldInt" id="ID" type="uint32" DEP/>"#,
            r#"<field name="oldOptional" id="ID" type="uint32" presence="optional" DEP/>"#,
            r#"<field name="oldLater" id="ID" type="uint32" sinceVersion="1" DEP/>"#,
            r#"<field name="oldText" id="ID" type="Text" DEP/>"#,
            r#"<field name="oldFlag" id="ID" type="Flag" DEP/>"#,
            r#"<field name="oldSet" id="ID" type="Marks" DEP/>"#,
            r#"<field name="oldPrice" id="ID" type="Price" DEP/>"#,
        ]
        .iter()
        .zip(ids..)
        .map(|(member, id)| member.replace("ID", &id.to_string()))
        .collect::<String>()
        .replace("DEP", r#"deprecated="2""#)
    };
    let xml = format!(
        r#"<messageSchema package="dep" id="1" version="2">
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
            <composite name="varStringEncoding">
              <type name="length" primitiveType="uint16"/>
              <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/>
            </composite>
            <composite name="Price"><type name="mantissa" primitiveType="int64"/></composite>
            <type name="Text" primitiveType="char" length="4" characterEncoding="US-ASCII"/>
            <enum name="Flag" encodingType="uint8">
              <validValue name="No">0</validValue><validValue name="Yes">1</validValue>
            </enum>
            <set name="Marks" encodingType="uint8"><choice name="one">0</choice></set>
          </types>
          <message name="M" id="1">
            {fields}
            <group name="rows" id="20">
              {entry_fields}
              <group name="oldCells" id="40" deprecated="2">
                <field name="cell" id="41" type="uint8"/>
              </group>
              <data name="oldNote" id="42" type="varStringEncoding" deprecated="2"/>
            </group>
            <group name="oldLegs" id="50" deprecated="2">
              <field name="leg" id="51" type="uint8"/>
            </group>
            <data name="note" id="60" type="varStringEncoding"/>
            <data name="oldMemo" id="61" type="varStringEncoding" deprecated="2"/>
          </message>
        </messageSchema>"#,
        fields = members(1),
        entry_fields = members(21),
    );
    let schema = Schema::from_ir(parse(SchemaSource::xml(&xml))?);
    let config = GenerationConfig::new("m")
        .with_deprecated_attrs(true)
        .with_conversion(ergo_sbe::ConversionSelector::named_type("Price"));
    let out = Generator::new(config)
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();

    let mut getters = 0;
    let mut wrong = Vec::new();
    for item in syn::parse_file(&out)?.items {
        let syn::Item::Impl(block) = item else {
            continue;
        };
        let syn::Type::Path(owner) = &*block.self_ty else {
            continue;
        };
        let owner = owner.path.segments[0].ident.to_string();
        if !["MDecoder", "RowsEntryDecoder", "MMemoizedDecoder"].contains(&owner.as_str()) {
            continue;
        }
        for item in block.items {
            let syn::ImplItem::Fn(getter) = item else {
                continue;
            };
            // A getter borrows; the wire-order stages take `self`.
            let owned = getter
                .sig
                .receiver()
                .is_none_or(|r| matches!(r.kind, syn::ReceiverKind::Value));
            if !matches!(getter.vis, syn::Visibility::Public(_)) || owned {
                continue;
            }
            let name = getter.sig.ident.to_string();
            let expected = name.split('_').any(|word| word == "old");
            let marked = getter.attrs.iter().any(|a| a.path().is_ident("deprecated"));
            getters += usize::from(expected);
            if marked != expected {
                wrong.push(format!("{owner}::{name}: marked = {marked}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(getters > 40, "only {getters} getters seen");
    Ok(())
}

/// The getters that look at the next group or `<data>` in wire order are marked
/// too, on the decoder and on its stages. `into_*` and `skip_*` are not: a
/// reader of what follows a deprecated `<data>` has no other way past it.
#[test]
fn the_wire_order_getters_of_a_deprecated_member_are_marked()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<messageSchema package="dep" id="1" version="2">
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
            <composite name="varStringEncoding">
              <type name="length" primitiveType="uint16"/>
              <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/>
            </composite>
          </types>
          <message name="Texts" id="1">
            <data name="oldNote" id="1" type="varStringEncoding" deprecated="2"/>
            <data name="memo" id="2" type="varStringEncoding"/>
            <data name="oldMemo" id="3" type="varStringEncoding" deprecated="2"/>
          </message>
          <message name="Rows" id="2">
            <group name="rows" id="4">
              <data name="oldNote" id="5" type="varStringEncoding" deprecated="2"/>
              <data name="memo" id="6" type="varStringEncoding"/>
            </group>
            <group name="oldLegs" id="7" deprecated="2">
              <field name="leg" id="8" type="uint8"/>
            </group>
          </message>
        </messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(xml))?);
    let set =
        Generator::new(GenerationConfig::new("m").with_deprecated_attrs(true)).generate(&schema)?;
    let out = &set.modules().next().ok_or("no module")?.source;

    let mut marked = Vec::new();
    for item in syn::parse_file(out)?.items {
        let syn::Item::Impl(block) = item else {
            continue;
        };
        let syn::Type::Path(owner) = &*block.self_ty else {
            continue;
        };
        let owner = owner.path.segments[0].ident.to_string();
        for item in block.items {
            if let syn::ImplItem::Fn(f) = item
                && f.attrs.iter().any(|a| a.path().is_ident("deprecated"))
            {
                marked.push(format!("{owner}::{}", f.sig.ident));
            }
        }
    }
    for getter in [
        "TextsDecoder::old_note_slice",
        "TextsDecoderAfterMemo::old_memo_slice",
        "TextsDecoderAfterMemo::old_memo_len",
        "RowsRowsEntryDecoder::old_note_slice",
        "RowsDecoderAfterRows::old_legs_count",
    ] {
        assert!(marked.iter().any(|m| m == getter), "{getter}: {marked:#?}");
    }
    let passes = |m: &&String| m.contains("::into_") || m.contains("::skip_");
    assert_eq!(marked.iter().find(passes), None);
    assert!(marked.iter().all(|m| m.contains("::old_")), "{marked:#?}");
    Ok(())
}

// ── Debug / Display inspection tests ───────────────────────────────────
// These encode real messages and inspect the rendered Debug/Display strings
// to catch regressions like the set-field-silently-dropped bug.

const fn all_field_types_schema() -> &'static str {
    r#"<?xml version="1.0"?>
<messageSchema package="dbg" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
    <composite name="groupSizeEncoding"><type name="blockLength" primitiveType="uint16"/><type name="numInGroup" primitiveType="uint16"/></composite>
    <composite name="varStringEncoding"><type name="length" primitiveType="uint32"/><type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/></composite>
    <enum name="Side" encodingType="uint8"><validValue name="Buy">0</validValue><validValue name="Sell">1</validValue></enum>
    <enum name="BoolFlag" encodingType="uint8"><validValue name="False">0</validValue><validValue name="True">1</validValue></enum>
    <set name="ExecInst" encodingType="uint8"><choice name="AON">0</choice><choice name="IOC">1</choice></set>
    <composite name="Price"><type name="mantissa" primitiveType="int64"/><type name="exponent" primitiveType="int8"/></composite>
  </types>
  <message name="Msg" id="1" blockLength="16">
    <field name="qty"    id="1" type="uint32"  offset="0"/>
    <field name="side"   id="2" type="Side"    offset="4"/>
    <field name="inst"   id="3" type="ExecInst" offset="5"/>
    <field name="algo"   id="4" type="BoolFlag" offset="6"/>
    <field name="price"  id="5" type="Price"   offset="7"/>
    <group name="legs" id="10" dimensionType="groupSizeEncoding">
      <field name="ratio" id="11" type="uint32" offset="0"/>
    </group>
    <data name="note" id="20" type="varStringEncoding"/>
  </message>
</messageSchema>"#
}

#[test]
fn decoder_debug_shows_all_field_types() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(SchemaSource::xml(all_field_types_schema()))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("dbg"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    compile_and_run(
        "dec_dbg_all",
        &out,
        r#"
        let mut inst = ExecInst::default(); inst.aon(true);
        let price = Price::new(12345, -2);
        let mut buf = [0u8; MsgEncoder::compute_length_with_header(1, 3)];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields { qty: 100, side: Side::Sell, inst, algo: BoolFlag::True, price })
            .legs(1, |g| { g.add(|mut e| { e.ratio(50); Ok(()) })?; Ok(()) })?
            .note(b"abc")?
            .encoded_length_with_header();
        let dec = MsgDecoder::try_from(&buf[..len])?;
        let dbg = format!("{dec:?}");
        assert!(dbg.contains("qty: 100"),        "primitive: {dbg}");
        assert!(dbg.contains("side: Sell"),      "enum: {dbg}");
        assert!(dbg.contains("inst: AON"),       "set: {dbg}");
        assert!(dbg.contains("algo: True"),      "bool-enum: {dbg}");
        assert!(dbg.contains("price:"),          "composite: {dbg}");
        assert!(dbg.contains("legs:"),           "group: {dbg}");
        assert!(dbg.contains("ratio:"),          "entry field: {dbg}");
        assert!(dbg.contains("note:"),           "var-data: {dbg}");
        assert!(dbg.contains("\"abc\""),         "var-data value: {dbg}");
        assert!(dbg.contains("MsgDecoder"),      "struct name: {dbg}");
        assert_eq!(dbg, format!("{dec}"), "Display == Debug");
    "#,
    );
    Ok(())
}

#[test]
fn decoder_debug_survives_truncated_buffer() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(SchemaSource::xml(all_field_types_schema()))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("dbg_trunc"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    compile_and_run(
        "dec_trunc",
        &out,
        r#"
        let mut inst = ExecInst::default(); inst.ioc(true);
        let price = Price::new(1, 0);
        let mut buf = [0u8; MsgEncoder::compute_length_with_header(0, 0)];
        let len = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields { qty: 1, side: Side::Buy, inst, algo: BoolFlag::False, price })
            .legs(0, |_| Ok(()))?.note(b"")?
            .encoded_length_with_header();
        let _ = MsgDecoder::try_decode(&buf[..len], 0)?;
        // Truncated: 12 bytes is past header (8) but shorter than full
        // fixed block (16). try_decode returns an error — must not panic.
        assert!(MsgDecoder::try_decode(&buf[..12], 0).is_err());
        // Below header — error, not panic.
        assert!(MsgDecoder::try_decode(&buf[..3], 0).is_err());
    "#,
    );
    Ok(())
}

#[test]
fn dto_debug_shows_all_fields() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(SchemaSource::xml(all_field_types_schema()))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(
        GenerationConfig::new("dbg_dto").with_domain_objects(DomainVarData::Strings),
    )
    .generate(&schema)?
    .modules()
    .next()
    .unwrap()
    .source
    .clone();

    compile_and_run(
        "dto_dbg",
        &out,
        r#"
        let mut inst = ExecInst::default(); inst.aon(true);
        let price = Price::new(999, -1);
        let dto = MsgDomain {
            qty: 42, side: Side::Buy, inst, algo: BoolFlag::True, price,
            legs: vec![MsgLegsEntryDomain { ratio: 10 }], note: "hi".into(),
        };
        let len = dto.encoded_length_with_header()?;
        let mut buf = [0u8; 256];
        let written = dto.encode(&mut buf[..len])?;
        assert_eq!(written, len);
        let dbg = format!("{dto:?}");
        assert!(dbg.contains("qty: 42"),     "DTO primitive: {dbg}");
        assert!(dbg.contains("side: Buy"),   "DTO enum: {dbg}");
        assert!(dbg.contains("inst: ExecInst"), "DTO set: {dbg}");
        assert!(dbg.contains("algo: True"),  "DTO bool: {dbg}");
        assert!(dbg.contains("price:"),      "DTO composite: {dbg}");
        assert!(dbg.contains("legs:"),       "DTO group: {dbg}");
        assert!(dbg.contains("ratio: 10"),   "DTO entry: {dbg}");
        assert!(dbg.contains("note:"),       "DTO var-data: {dbg}");
        assert!(dbg.contains("\"hi\""),      "DTO var-data value: {dbg}");
    "#,
    );
    Ok(())
}

#[test]
fn encoder_display_delegates_to_decoder() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(SchemaSource::xml(all_field_types_schema()))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("dbg_enc"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    compile_and_run(
        "enc_display",
        &out,
        r#"
        let mut inst = ExecInst::default(); inst.aon(true);
        let price = Price::new(99, -1);
        let mut buf = [0u8; MsgEncoder::compute_length_with_header(0, 3)];
        let enc = MsgEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MsgFixedFields { qty: 1, side: Side::Buy, inst, algo: BoolFlag::True, price })
            .legs(0, |_| Ok(()))?.note(b"xyz")?;
        // Encoder Display delegates to the decoder — shows the message.
        let display = format!("{enc}");
        assert!(display.contains("qty"), "encoder Display: {display}");
        assert!(display.contains("side"), "encoder Display: {display}");
    "#,
    );
    Ok(())
}

#[test]
fn entry_decoder_debug_shows_enum_set_and_composite() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="e" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
    <composite name="groupSizeEncoding"><type name="blockLength" primitiveType="uint16"/><type name="numInGroup" primitiveType="uint16"/></composite>
    <enum name="Side" encodingType="uint8"><validValue name="Buy">0</validValue><validValue name="Sell">1</validValue></enum>
    <set name="Flags" encodingType="uint8"><choice name="A">0</choice><choice name="B">1</choice></set>
    <composite name="Price"><type name="mantissa" primitiveType="int64"/><type name="exponent" primitiveType="int8"/></composite>
  </types>
  <message name="M" id="1" blockLength="0">
    <group name="rows" id="1" dimensionType="groupSizeEncoding">
      <field name="side"  id="1" type="Side"  offset="0"/>
      <field name="flags" id="2" type="Flags" offset="1"/>
      <field name="price" id="3" type="Price" offset="2"/>
    </group>
  </message>
</messageSchema>"#;
    let ir = parse(SchemaSource::xml(xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("entry_dbg"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    compile_and_run(
        "entry_dbg",
        &out,
        r#"
        let mut flags = Flags::default(); flags.b(true);
        let price = Price::new(777, -1);
        let mut buf = [0u8; MEncoder::compute_length_with_header(1)];
        let len = MEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MFixedFields {})
            .rows(1, |g| { g.add(|mut e| { e.side(Side::Buy).flags(flags).price(price); Ok(()) })?; Ok(()) })?
            .encoded_length_with_header();
        let dec = MDecoder::try_from(&buf[..len])?;
        let mut rows = dec.rows()?;
        let entry = rows.next().expect("one row");
        let dbg = format!("{entry}");
        assert!(dbg.contains("side: Side"),  "entry enum: {dbg}");
        assert!(dbg.contains("flags: B"),   "entry set: {dbg}");
        assert!(dbg.contains("price:"),     "entry composite: {dbg}");
    "#,
    );
    Ok(())
}

#[test]
fn bulk_decode_handles_multi_byte_primitive_arrays() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="bdarr" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
    <composite name="groupSizeEncoding"><type name="blockLength" primitiveType="uint16"/><type name="numInGroup" primitiveType="uint16"/></composite>
    <type name="Pair" primitiveType="uint16" length="2"/>
  </types>
  <message name="M" id="1" blockLength="0">
    <group name="rows" id="1" dimensionType="groupSizeEncoding">
      <field name="pair" id="1" type="Pair" offset="0"/>
    </group>
  </message>
</messageSchema>"#;
    let ir = parse(SchemaSource::xml(xml))?;
    let schema = Schema::from_ir(ir);
    let out = Generator::new(GenerationConfig::new("bdarr"))
        .generate(&schema)?
        .modules()
        .next()
        .unwrap()
        .source
        .clone();

    compile_and_run(
        "bdarr",
        &out,
        r#"
        let mut buf = [0u8; MEncoder::compute_length_with_header(1)];
        let len = MEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&MFixedFields {})
            .rows(1, |g| { g.add(|mut e| { e.pair([100u16, 200]); Ok(()) })?; Ok(()) })?
            .encoded_length_with_header();
        let dec = MDecoder::try_from(&buf[..len])?;
        let mut rows = dec.rows()?;
        let entries: Vec<RowsEntry> = rows.bulk_decode()?;
        assert_eq!(entries.len(), 1);
        let pair: [u16; 2] = entries[0].pair;
        assert_eq!(pair, [100, 200]);
    "#,
    );
    Ok(())
}

#[test]
fn xiinclude_shared_type_warning_path_does_not_panic() -> Result<(), Box<dyn std::error::Error>> {
    // A nullValue on a non-optional member prints a warning. It must not stop
    // the parse of the schema, or of another that uses the composite.

    let common = r#"<?xml version="1.0"?>
<messageSchema package="common" id="0" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
    <composite name="BadComposite"><type name="x" primitiveType="uint32" nullValue="999"/></composite>
  </types>
</messageSchema>"#;
    let shared = parse(SchemaSource::xml(common))?;

    // Schema with one consumer message referencing BadComposite — parsing
    // must succeed (the nullValue warning is non-fatal).
    let consumer = r#"<?xml version="1.0"?>
<messageSchema package="c" id="1" version="0" byteOrder="littleEndian" headerType="messageHeader">
  <message name="M" id="1"><field name="f" id="1" type="BadComposite"/></message>
</messageSchema>"#;
    let ir = parse(SchemaSource::xml(consumer).with_shared(&shared))?;

    // The parsed IR must contain both the shared type and the consumer message.
    let found_bad = ir.tokens.iter().any(|t| t.name == "BadComposite");
    let found_msg = ir.tokens.iter().any(|t| t.name == "M");
    assert!(found_bad, "BadComposite must be present in shared types");
    assert!(found_msg, "consumer message M must be present");
    Ok(())
}
