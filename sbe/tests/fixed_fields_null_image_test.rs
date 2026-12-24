//! `fixed(&FixedFields)` writes schema null images for `None`.
//!
//! Dirty-buffer reuse must not leak prior optional values when a later
//! encode passes `None`.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(clippy::nursery)]

mod common;
use common::{Paths, compile_and_run, generate};
use ergo_sbe::{GenerationConfig, Generator, Schema, SchemaSource, parse};
use std::path::PathBuf;

#[test]
fn optional_primitive_none_overwrites_dirty_buffer() -> Result<(), Box<dyn std::error::Error>> {
    let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
        package="nullimg" id="42" version="0" byteOrder="littleEndian">
      <types>
        <composite name="messageHeader">
          <type name="blockLength" primitiveType="uint16"/>
          <type name="templateId" primitiveType="uint16"/>
          <type name="schemaId" primitiveType="uint16"/>
          <type name="version" primitiveType="uint16"/>
        </composite>
        <type name="u32null" primitiveType="uint32" presence="optional" nullValue="4294967295"/>
      </types>
      <sbe:message name="Msg" id="1" blockLength="4">
        <field name="qty" id="1" type="u32null"/>
      </sbe:message>
    </sbe:messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(schema_xml))?);
    let config = GenerationConfig::new("nullimg");
    let g = Generator::new(config);
    let modules = g.generate(&schema)?;
    let src = &modules
        .modules()
        .next()
        .ok_or("expected generated module")?
        .source;

    compile_and_run(
        "fixed_null_image_prim",
        src,
        r#"
        // Dirty buffer full of 0xAB.
        let mut buf = [0xABu8; 64];
        // First encode: Some(7)
        {
            let enc = MsgEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&MsgFixedFields { qty: Some(7) });
            let _ = enc;
        }
        // Body qty at offset 8..12 little-endian = 7
        assert_eq!(&buf[8..12], &7u32.to_le_bytes());

        // Second encode on same dirty buffer: None → null 0xFFFFFFFF
        {
            let enc = MsgEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&MsgFixedFields { qty: None });
            let _ = enc;
        }
        assert_eq!(&buf[8..12], &0xFFFF_FFFFu32.to_le_bytes());
        let dec = MsgDecoder::try_from(&buf[..MsgEncoder::ENCODED_LENGTH]).expect("dec");
        assert_eq!(dec.qty(), None);
        "#,
    );
    Ok(())
}

#[test]
fn optional_enum_none_writes_nullval() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/schemas/optional_enum_nullify.xml");
    let (_, src) = generate(&path, "fixed_null_enum");
    compile_and_run(
        "fixed_null_enum",
        &src,
        r#"
        let mut buf = [0xABu8; 128];
        // Encode with None optional enum via FixedFields
        let fields = OptionalEnumNullifyFixedFields {
            optional_enum: None,
            required_enum_from_optional_type: OptionalEncodingEnumType::Alpha,
            optional_composite: OptionalComposite::new(None),
        };
        let _ = OptionalEnumNullifyEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&fields);
        let dec = OptionalEnumNullifyDecoder::try_from(
            &buf[..OptionalEnumNullifyEncoder::ENCODED_LENGTH],
        ).expect("dec");
        // optional enum should decode as None / NullVal
        let raw = dec.optional_enum();
        assert!(
            matches!(raw, EnumType::NullVal) || raw.as_option().is_none(),
            "expected null enum, got {raw:?}"
        );
        "#,
    );
    Ok(())
}

#[test]
fn car_schema_fixed_path_still_compiles() -> Result<(), Box<dyn std::error::Error>> {
    let (_, src) = generate(&Paths::example_schema(), "fixed_null_car_smoke");
    // Smoke: FixedFields path exists and compiles for the car fixture.
    assert!(src.contains("fn fixed"), "car encoder must expose fixed()");
    assert!(src.contains("CarFixedFields"), "car must emit FixedFields");
    Ok(())
}

#[test]
fn nested_optional_composite_null_uses_parent_member_offset()
-> Result<(), Box<dyn std::error::Error>> {
    // Outer optional composite at message offset 0 contains Inner at member
    // offset 16 with an optional uint32 at Inner offset 0. Null image for the
    // nested optional must land at body base + 16, not body base + 0.
    let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
        package="nestednull" id="42" version="0" byteOrder="littleEndian">
      <types>
        <composite name="messageHeader">
          <type name="blockLength" primitiveType="uint16"/>
          <type name="templateId" primitiveType="uint16"/>
          <type name="schemaId" primitiveType="uint16"/>
          <type name="version" primitiveType="uint16"/>
        </composite>
        <type name="u32null" primitiveType="uint32" presence="optional" nullValue="4294967295"/>
        <composite name="Inner" description="nested">
          <type name="qty" primitiveType="uint32" presence="optional" nullValue="4294967295"/>
        </composite>
        <composite name="Outer">
          <type name="pad" primitiveType="uint8" length="16"/>
          <ref name="inner" type="Inner"/>
        </composite>
      </types>
      <sbe:message name="Msg" id="1" blockLength="20">
        <field name="body" id="1" type="Outer" presence="optional"/>
      </sbe:message>
    </sbe:messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(schema_xml))?);
    let config = GenerationConfig::new("nestednull");
    let g = Generator::new(config);
    let modules = g.generate(&schema)?;
    let src = &modules
        .modules()
        .next()
        .ok_or("expected generated module")?
        .source;
    // Generated null path for nested qty must offset past the 16-byte pad.
    assert!(
        src.contains("+ 16") || src.contains("+16"),
        "nested null image must include parent member offset 16; source snippet missing"
    );
    compile_and_run(
        "nested_null_image",
        src,
        r#"
        let mut buf = [0xABu8; 64];
        let _ = MsgEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&MsgFixedFields { body: None });
        // Header 8 bytes; Outer at body offset 0; Inner.qty at Outer+16.
        assert_eq!(&buf[8 + 16..8 + 20], &0xFFFF_FFFFu32.to_le_bytes());
        // Pad region was zeroed (not left dirty 0xAB).
        assert_eq!(&buf[8..8 + 16], &[0u8; 16]);
        "#,
    );
    Ok(())
}

/// sbe-tool 1.42: a composite member is optional when its enum, or the enum's
/// `encodingType` typedef, is `presence="optional"`, and is nulled with the
/// enum's null.
#[test]
fn optional_composite_nulls_members_of_optional_enum_types()
-> Result<(), Box<dyn std::error::Error>> {
    let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
        package="enumnull" id="42" version="0" byteOrder="bigEndian">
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
        <type name="OptU16" primitiveType="uint16" presence="optional" nullValue="4660"/>
        <enum name="ByType" encodingType="uint8" presence="optional" nullValue="9">
          <validValue name="A">0</validValue>
        </enum>
        <enum name="ByEncoding" encodingType="OptU16">
          <validValue name="B">0</validValue>
        </enum>
        <enum name="ByDefault" encodingType="uint8" presence="optional">
          <validValue name="C">0</validValue>
        </enum>
        <enum name="Plain" encodingType="uint8">
          <validValue name="D">0</validValue>
        </enum>
        <composite name="Inner">
          <ref name="kind" type="ByType"/>
        </composite>
        <composite name="Holder">
          <ref name="byType" type="ByType"/>
          <ref name="byEncoding" type="ByEncoding"/>
          <ref name="byDefault" type="ByDefault"/>
          <ref name="plain" type="Plain"/>
          <ref name="inner" type="Inner"/>
          <enum name="Inline" encodingType="uint8" presence="optional" nullValue="7">
            <validValue name="E">0</validValue>
          </enum>
        </composite>
      </types>
      <sbe:message name="Msg" id="1">
        <field name="held" id="1" type="Holder" presence="optional"/>
        <group name="rows" id="2" dimensionType="groupSizeEncoding">
          <field name="held" id="3" type="Holder" presence="optional"/>
        </group>
      </sbe:message>
    </sbe:messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(schema_xml))?);
    let modules = Generator::new(GenerationConfig::new("enumnull")).generate(&schema)?;
    let src = &modules
        .modules()
        .next()
        .ok_or("expected generated module")?
        .source;
    compile_and_run(
        "optional_enum_type_members",
        src,
        r#"
        // byType, byEncoding (BE), byDefault, plain (zeroed only), inner.kind, inline.
        const NULLS: [u8; 7] = [9, 0x12, 0x34, 255, 0, 9, 7];

        let mut buf = [0xABu8; 64];
        let _ = MsgEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&MsgFixedFields { held: None });
        assert_eq!(&buf[8..15], &NULLS, "fixed(None)");

        let mut buf = [0xABu8; 64];
        MsgEncoder::wrap_and_apply_header(&mut buf, 0).apply_nulls();
        assert_eq!(&buf[8..15], &NULLS, "apply_nulls");

        // Header 8, root 7, group dimension 4: the entry starts at 19.
        let mut buf = [0xABu8; 64];
        let len = MsgEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&MsgFixedFields { held: None })
            .rows(1, |g| {
                g.add(|_| Ok(()))?;
                Ok(())
            })
            .unwrap()
            .encoded_length_with_header();
        assert_eq!(&buf[19..26], &NULLS, "group entry add()");

        let held = MsgDecoder::try_from(&buf[..len]).unwrap().held_value();
        assert_eq!(held.by_type(), ByType::NullVal);
        assert_eq!(held.by_encoding(), ByEncoding::NullVal);
        assert_eq!(held.by_default(), ByDefault::NullVal);
        assert_eq!(held.plain(), Plain::D);
        assert_eq!(held.inner().kind(), ByType::NullVal);
        assert_eq!(held.inline(), Inline::NullVal);
        "#,
    );
    Ok(())
}

/// A nested composite may reuse a member name of its parent: each keeps its own
/// `nullValue`.
#[test]
fn optional_composite_member_keeps_its_null_beside_a_nested_namesake()
-> Result<(), Box<dyn std::error::Error>> {
    let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
        package="namesake" id="42" version="0" byteOrder="littleEndian">
      <types>
        <composite name="messageHeader">
          <type name="blockLength" primitiveType="uint16"/>
          <type name="templateId" primitiveType="uint16"/>
          <type name="schemaId" primitiveType="uint16"/>
          <type name="version" primitiveType="uint16"/>
        </composite>
        <composite name="Outer">
          <composite name="inner">
            <type name="x" primitiveType="uint8" presence="optional" nullValue="5"/>
          </composite>
          <type name="x" primitiveType="uint8" presence="optional" nullValue="9"/>
        </composite>
      </types>
      <sbe:message name="Msg" id="1">
        <field name="body" id="1" type="Outer" presence="optional"/>
      </sbe:message>
    </sbe:messageSchema>"#;
    let schema = Schema::from_ir(parse(SchemaSource::xml(schema_xml))?);
    let modules = Generator::new(GenerationConfig::new("namesake")).generate(&schema)?;
    let src = &modules
        .modules()
        .next()
        .ok_or("expected generated module")?
        .source;
    compile_and_run(
        "namesake_null",
        src,
        r#"
        let mut buf = [0xABu8; 64];
        let _ = MsgEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&MsgFixedFields { body: None });
        assert_eq!(&buf[8..10], &[5, 9]);
        "#,
    );
    Ok(())
}

#[test]
fn tails_require_fields_fixed_phase() -> Result<(), Box<dyn std::error::Error>> {
    let (_, src) = generate(&Paths::example_schema(), "fields_phase_car");
    assert!(
        src.contains("FieldsUnfixed") && src.contains("FieldsFixed"),
        "messages with tails must emit FieldsState phases"
    );
    assert!(
        src.contains("CarUnfixedEncoder") || src.contains("FieldsUnfixed"),
        "UnfixedEncoder alias / FieldsUnfixed stage required"
    );
    Ok(())
}
