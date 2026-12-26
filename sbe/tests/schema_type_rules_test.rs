//! What a schema's types mean, where the official sbe-tool gives the rule: the
//! version a type adds to its fields, the order types may be declared in, the
//! enum value a constant names, and a `length` of 1.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::{Paths, compile_and_run, generate_inline};
use ergo_sbe::{DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HEADERS: &str = r#"
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint16"/>
    </composite>"#;

/// `types` are whole `<types>` blocks.
fn schema(types: &str, messages: &str) -> String {
    format!(
        r#"<messageSchema package="rules" id="1" version="5" byteOrder="littleEndian">
  <types>{HEADERS}</types>
  {types}
  {messages}
</messageSchema>"#
    )
}

fn refusal(xml: &str) -> String {
    match parse(SchemaSource::xml(xml)) {
        Ok(_) => "accepted".into(),
        Err(error) => error.to_string(),
    }
}

/// A type newer than its field makes the field as new (sbe-tool takes the larger
/// of the two versions), so a frame written before the type existed decodes.
#[test]
fn a_field_is_as_new_as_its_type() -> TestResult {
    let xml = schema(
        r#"<types>
    <enum name="Side" encodingType="uint8" sinceVersion="3">
      <validValue name="Buy">1</validValue>
    </enum>
    <set name="Flags" encodingType="uint8" sinceVersion="3"><choice name="live">0</choice></set>
    <composite name="Pair" sinceVersion="3"><type name="lo" primitiveType="uint16"/></composite>
    <type name="Late" primitiveType="uint16" sinceVersion="3"/>
  </types>"#,
        r#"<message name="Order" id="1">
    <field name="qty" id="1" type="uint32"/>
    <field name="late" id="2" type="Late" sinceVersion="1"/>
    <field name="side" id="3" type="Side"/>
    <field name="flags" id="4" type="Flags" sinceVersion="2"/>
    <field name="pair" id="5" type="Pair"/>
    <group name="legs" id="6">
      <field name="qty" id="7" type="uint8"/>
      <field name="side" id="8" type="Side"/>
      <field name="flags" id="9" type="Flags"/>
      <field name="pair" id="10" type="Pair"/>
      <group name="fills" id="11">
        <field name="qty" id="12" type="uint8"/>
        <field name="side" id="13" type="Side"/>
        <field name="flags" id="14" type="Flags"/>
        <field name="pair" id="15" type="Pair"/>
      </group>
    </group>
  </message>
  <message name="Newer" id="2" sinceVersion="3">
    <field name="side" id="1" type="Side"/>
    <group name="legs" id="2"><field name="pair" id="3" type="Pair"/></group>
  </message>
  <message name="Mixed" id="3">
    <group name="legs" id="1" sinceVersion="4"><field name="side" id="2" type="Side"/></group>
  </message>"#,
    );
    let src = generate_inline(
        &xml,
        GenerationConfig::new("type_versions").with_domain_objects(DomainVarData::Bytes),
    )?;
    compile_and_run(
        "type_versions",
        &src,
        r#"
        // Version 2: the field `late` is older than that, its type is not.
        let old = [
            4u8, 0, 1, 0, 1, 0, 2, 0, // header, blockLength 4
            7, 0, 0, 0,               // qty
            1, 0, 2, 0,               // legs: two entries of one byte
            8, 1, 0, 1, 0, 9,         // qty, fills: one entry of one byte
            10, 1, 0, 0, 0,           // qty, no fills
        ];
        let dec = OrderDecoder::try_decode(&old, 0)?;
        assert_eq!((dec.qty(), dec.late()), (7, None));
        assert_eq!((dec.side(), dec.flags(), dec.pair_value()), (None, None, None));
        let legs = dec.legs()?.collect::<Result<Vec<_>, _>>()?;
        assert_eq!(legs.iter().map(|l| l.qty()).collect::<Vec<_>>(), [8, 10]);
        for leg in &legs {
            assert_eq!((leg.side(), leg.flags(), leg.pair_value()), (None, None, None));
            for fill in leg.fills()? {
                assert_eq!(fill.qty(), 9);
                assert_eq!((fill.side(), fill.flags(), fill.pair_value()), (None, None, None));
            }
        }
        let dto = OrderDomain::try_from_slice_with_header(&old, 0)?;
        assert_eq!((dto.qty, dto.side, dto.legs.len()), (7, None, 2));

        // The new version reads what it wrote.
        let new = OrderDomain {
            qty: 1,
            late: Some(2),
            side: Some(Side::Buy),
            flags: Some(Flags(1)),
            pair: Some(Pair::new(3)),
            legs: vec![],
        };
        let mut buf = [0u8; 64];
        let len = new.encode(&mut buf)?;
        assert_eq!(&buf[8..len], [1, 0, 0, 0, 2, 0, 1, 1, 3, 0, 5, 0, 0, 0]);
        let dec = OrderDecoder::try_decode(&buf[..len], 0)?;
        assert_eq!((dec.late(), dec.side(), dec.pair_value()), (Some(2), Some(Side::Buy), Some(Pair::new(3))));

        // A message or group as new as the type always has it: no `Option`.
        let newer = [1u8, 0, 2, 0, 1, 0, 3, 0, 1, 2, 0, 1, 0, 5, 0];
        let dec = NewerDecoder::try_decode(&newer, 0)?;
        let side: Side = dec.side();
        assert_eq!(side, Side::Buy);
        let pair: Pair = dec.legs()?.next().ok_or("no leg")?.pair_value();
        assert_eq!(pair, Pair::new(5));
        let mixed = [0u8, 0, 3, 0, 1, 0, 4, 0, 1, 0, 1, 0, 1];
        let side: Side = MixedDecoder::try_decode(&mixed, 0)?.legs()?.next().ok_or("no leg")?.side();
        assert_eq!(side, Side::Buy);
        "#,
    );
    // An encoder for a version before the type leaves the field out.
    let src = generate_inline(&xml, GenerationConfig::new("before").with_encode_version(2))?;
    compile_and_run(
        "type_versions_encode",
        &src,
        r#"
        let mut buf = [0u8; 32];
        let len = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&OrderFixedFields { qty: 7 })
            .legs(0, |_| Ok(()))?
            .encoded_length_with_header();
        assert_eq!(&buf[..len], [4, 0, 1, 0, 1, 0, 2, 0, 7, 0, 0, 0, 1, 0, 0, 0]);
        "#,
    );
    Ok(())
}

/// Version numbers belong to one schema: the version a shared type has in its
/// own schema says nothing about the frames of the schema that shares it.
#[test]
fn a_shared_type_does_not_bring_its_version() -> TestResult {
    let common = parse(SchemaSource::xml(&schema(
        r#"<types>
    <enum name="Side" encodingType="uint8" sinceVersion="3">
      <validValue name="Buy">1</validValue>
    </enum>
  </types>"#,
        "",
    )))?;
    let consumer = r#"<messageSchema package="user" id="2" version="4" byteOrder="littleEndian">
  <message name="Order" id="1"><field name="side" id="1" type="Side"/></message>
</messageSchema>"#;
    let ir = parse(SchemaSource::xml(consumer).with_shared(&common))?;
    let set = Generator::new(GenerationConfig::new("user")).generate(&Schema::from_ir(ir))?;
    compile_and_run(
        "shared_type_version",
        &set.modules().next().ok_or("no module")?.source,
        r#"
        let frame = [1u8, 0, 1, 0, 2, 0, 0, 0, 1];
        let side: Side = OrderDecoder::try_decode(&frame, 0)?.side();
        assert_eq!(side, Side::Buy);
        "#,
    );
    Ok(())
}

/// sbe-tool's own test schema gives a version to a composite and not to its
/// field: both codecs read the field as absent from an older frame.
#[test]
fn a_composite_newer_than_its_field_is_absent_as_in_sbe_tool() {
    common::dual_encode_run(
        "keywords_versions",
        &Paths::sbe_tool_test_resource("dto-test-schema.xml"),
        "dto_test",
        r###"
        use tool::{Either, ReadBuf, message_header_codec,
            keywords_codec::decoder::KeywordsDecoder as ToolDec};

        let frame = [1u8; 512];
        for (version, present) in [(3u16, false), (4, true)] {
            let tool = <ToolDec as Default>::default().wrap(
                ReadBuf::new(&frame),
                message_header_codec::ENCODED_LENGTH,
                KeywordsDecoder::BLOCK_LENGTH as u16,
                version,
            );
            assert_eq!(matches!(tool.true_decoder(), Either::Right(_)), present);
            let ergo = KeywordsDecoder::wrap(&frame, 0, KeywordsDecoder::BLOCK_LENGTH, version);
            assert_eq!(ergo.true__value().is_some(), present, "version {version}");
        }
        "###,
    );
}

/// Types may be declared in any order, as sbe-tool looks a name up in the whole
/// document: an enum or a set above its `encodingType`, in the same block or an
/// earlier one, and one inside a composite.
#[test]
fn types_may_be_declared_in_any_order() -> TestResult {
    let xml = schema(
        r#"<types>
    <enum name="Side" encodingType="sideCode"><validValue name="Buy">1</validValue></enum>
    <set name="Flags" encodingType="bits8"><choice name="live">1</choice></set>
    <type name="sideCode" primitiveType="uint8" nullValue="9"/>
    <type name="bits8" primitiveType="uint8"/>
    <enum name="Venue" encodingType="venueCode"><validValue name="Main">7</validValue></enum>
    <set name="Marks" encodingType="bits16"><choice name="last">15</choice></set>
    <composite name="Leg">
      <enum name="Kind" encodingType="venueCode"><validValue name="Call">2</validValue></enum>
      <set name="Bits" encodingType="bits16"><choice name="first">0</choice></set>
      <ref name="venue" type="Venue"/>
    </composite>
  </types>
  <types>
    <type name="venueCode" primitiveType="uint16"/>
    <type name="bits16" primitiveType="uint16"/>
  </types>"#,
        r#"<message name="Order" id="1">
    <field name="side" id="1" type="Side"/>
    <field name="flags" id="2" type="Flags"/>
    <field name="venue" id="3" type="Venue"/>
    <field name="marks" id="4" type="Marks"/>
    <field name="leg" id="5" type="Leg"/>
  </message>"#,
    );
    let src = generate_inline(&xml, GenerationConfig::new("any_order"))?;
    compile_and_run(
        "any_order",
        &src,
        r#"
        let mut buf = [0u8; 32];
        let len = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&OrderFixedFields {
                side: Side::Buy,
                flags: Flags(2),
                venue: Venue::Main,
                marks: Marks(0x8000),
                leg: Leg::new(Kind::Call, Bits(1), Venue::Main),
            })
            .encoded_length_with_header();
        assert_eq!(&buf[8..len], [1, 2, 7, 0, 0, 0x80, 2, 0, 1, 0, 7, 0]);
        assert_eq!(Side::NullVal as u8, 9);
        "#,
    );

    // A name that nothing declares is still refused, at the element that uses it.
    for (types, message) in [
        (
            r#"<enum name="E" encodingType="gone"><validValue name="A">1</validValue></enum>"#,
            "invalid enum encodingType: gone",
        ),
        (
            r#"<set name="S" encodingType="gone"><choice name="a">1</choice></set>"#,
            "invalid set encodingType: gone",
        ),
        (
            r#"<composite name="C"><enum name="E" encodingType="gone"><validValue name="A">1</validValue></enum></composite>"#,
            "invalid enum encodingType: gone",
        ),
        (
            r#"<composite name="C"><ref name="e" type="E"/></composite>
               <enum name="E" encodingType="C"><validValue name="A">1</validValue></enum>"#,
            "ref types cannot create circular dependencies",
        ),
    ] {
        let error = refusal(&schema(
            &format!("<types>{types}</types>"),
            r#"<message name="M" id="1"><field name="f" id="1" type="uint8"/></message>"#,
        ));
        assert!(error.contains(message), "{types}: {error}");
    }
    Ok(())
}

/// The `valueRef` of a constant `<type>` must name a value of an enum with the
/// type's own encoding, as sbe-tool checks. The enum may come later.
#[test]
fn a_value_ref_on_an_integer_type_is_checked() -> TestResult {
    let with = |types: &str| {
        schema(
            &format!(
                r#"<types>{types}</types>
  <types>
    <enum name="Unit" encodingType="uint8"><validValue name="nano">9</validValue></enum>
    <enum name="Wide" encodingType="uint16"><validValue name="big">300</validValue></enum>
  </types>"#
            ),
            r#"<message name="M" id="1"><field name="t" id="1" type="T"/></message>"#,
        )
    };
    let top = |prim: &str, value_ref: &str| {
        with(&format!(
            r#"<type name="T" primitiveType="{prim}" presence="constant" valueRef="{value_ref}"/>"#
        ))
    };
    let member = |prim: &str, value_ref: &str| {
        with(&format!(
            r#"<composite name="T">
      <type name="time" primitiveType="uint64"/>
      <type name="unit" primitiveType="{prim}" presence="constant" valueRef="{value_ref}"/>
    </composite>"#
        ))
    };
    let mut wrong = Vec::new();
    for (prim, value_ref, why) in [
        ("uint8", "Nope.nano", "valueRef enum name not found: Nope"),
        (
            "uint8",
            "Unit.micro",
            "valueRef validValue name not found: Unit.micro",
        ),
        ("uint8", "Unit", "expected enum-name.valid-value-name"),
        ("uint8", "Wide.big", "valueRef does not match field type"),
        ("int8", "Unit.nano", "valueRef does not match field type"),
        ("double", "Unit.nano", "valueRef does not match field type"),
    ] {
        for (place, xml) in [
            ("type", top(prim, value_ref)),
            ("member", member(prim, value_ref)),
        ] {
            let error = refusal(&xml);
            if !error.contains(why) {
                wrong.push(format!(
                    "{place} {prim} {value_ref}: want {why:?}, got {error}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    let xml = member("uint8", "Unit.nano").replace(
        r#"<composite name="T">"#,
        r#"<type name="Whole" primitiveType="uint16" presence="constant" valueRef="Wide.big"/>
    <composite name="Own">
      <enum name="Inner" encodingType="uint8"><validValue name="x">4</validValue></enum>
      <type name="same" primitiveType="uint8" presence="constant" valueRef="Inner.x"/>
    </composite>
    <composite name="T">"#,
    );
    let xml = xml.replace(
        r#"type="T"/>"#,
        r#"type="T"/><field name="w" id="2" type="Whole"/><field name="own" id="3" type="Own"/>"#,
    );
    let src = generate_inline(&xml, GenerationConfig::new("value_refs"))?;
    compile_and_run(
        "value_refs",
        &src,
        r#"
        let buf = [9u8, 0, 1, 0, 1, 0, 5, 0, 1, 0, 0, 0, 0, 0, 0, 0, 4];
        let dec = MDecoder::try_decode(&buf, 0)?;
        assert_eq!((dec.t_value().unit(), dec.w(), dec.own_value().same()), (9, 300, 4));
        "#,
    );
    Ok(())
}

/// `length="1"` is one value, not an array, as in sbe-tool: an optional one
/// keeps its null at every location.
#[test]
fn a_length_of_one_is_a_scalar() -> TestResult {
    let xml = schema(
        r#"<types>
    <type name="Px" primitiveType="int16" length="1" presence="optional" nullValue="-1"/>
    <type name="Qty" primitiveType="uint32" length="1"/>
    <type name="Code" primitiveType="char" length="1" presence="optional"/>
    <composite name="Pair">
      <ref name="px" type="Px"/>
      <type name="qty" primitiveType="uint8" length="1"/>
    </composite>
  </types>"#,
        r#"<message name="Order" id="1">
    <field name="px" id="1" type="Px"/>
    <field name="qty" id="2" type="Qty"/>
    <field name="code" id="3" type="Code"/>
    <field name="pair" id="4" type="Pair"/>
    <group name="legs" id="5">
      <field name="px" id="6" type="Px"/>
      <field name="code" id="7" type="Code"/>
      <group name="fills" id="8">
        <field name="px" id="9" type="Px"/>
        <field name="qty" id="10" type="Qty"/>
      </group>
    </group>
  </message>"#,
    );
    let src = generate_inline(
        &xml,
        GenerationConfig::new("length_one").with_domain_objects(DomainVarData::Bytes),
    )?;
    compile_and_run(
        "length_one",
        &src,
        r#"
        let frame = [
            10u8, 0, 1, 0, 1, 0, 5, 0,        // header, blockLength 10
            0xff, 0xff, 2, 0, 0, 0, 0,        // px null, qty 2, code null
            0xff, 0xff, 3,                    // pair: px null, qty 3
            3, 0, 1, 0, 0xff, 0xff, b'x',     // legs: px null, code x
            6, 0, 1, 0, 0xff, 0xff, 5, 0, 0, 0, // fills: px null, qty 5
        ];
        let dec = OrderDecoder::try_decode(&frame, 0)?;
        assert_eq!((dec.px(), dec.qty(), dec.code()), (None, 2u32, None));
        assert_eq!((dec.pair_value().px(), dec.pair_value().qty()), (None, 3u8));
        let dto = OrderDomain::try_from_slice_with_header(&frame, 0)?;
        assert_eq!((dto.px, dto.qty, dto.code), (None, 2, None));
        assert_eq!((dto.legs[0].px, dto.legs[0].code), (None, Some(b'x')));
        assert_eq!((dto.legs[0].fills[0].px, dto.legs[0].fills[0].qty), (None, 5));
        let mut again = [0u8; 64];
        let len = dto.encode(&mut again)?;
        assert_eq!(&again[..len], frame);
        "#,
    );
    Ok(())
}

/// `<ref sinceVersion>` replaces the type's version, as in sbe-tool
/// (`CompositeType`), so a schema older than the type can share the composite.
#[test]
fn a_ref_version_replaces_its_types() -> TestResult {
    let common = parse(SchemaSource::xml(&schema(
        r#"<types>
    <type name="Ticks" primitiveType="uint16" sinceVersion="3"/>
    <composite name="Price">
      <ref name="ticks" type="Ticks" sinceVersion="1"/>
      <type name="same" type="Ticks" sinceVersion="1"/>
    </composite>
  </types>"#,
        "",
    )))?;
    let consumer = r#"<messageSchema package="user" id="2" version="1" byteOrder="littleEndian">
  <message name="Order" id="1"><field name="price" id="1" type="Price"/></message>
</messageSchema>"#;
    parse(SchemaSource::xml(consumer).with_shared(&common))?;
    Ok(())
}

/// A constant member may take its value from an inline enum declared below it.
#[test]
fn a_value_ref_may_name_a_later_inline_enum() -> TestResult {
    let xml = schema(
        r#"<types>
    <composite name="Own">
      <type name="same" primitiveType="uint8" presence="constant" valueRef="Inner.x"/>
      <enum name="Inner" encodingType="uint8"><validValue name="x">4</validValue></enum>
    </composite>
  </types>"#,
        r#"<message name="M" id="1"><field name="own" id="1" type="Own"/></message>"#,
    );
    let src = generate_inline(&xml, GenerationConfig::new("later_inline"))?;
    compile_and_run(
        "later_inline",
        &src,
        r#"
        let buf = [1u8, 0, 1, 0, 1, 0, 5, 0, 4];
        let dec = MDecoder::try_decode(&buf, 0)?;
        assert_eq!(dec.own_value().same(), 4);
        "#,
    );
    Ok(())
}

/// An explicit `<ref sinceVersion="0">` counts as stated, and the version of a
/// `<ref>` reaches the enum's, set's or composite's own token too, so a
/// version-1 schema can share a composite of newer types.
#[test]
fn a_ref_version_reaches_every_kind_of_type() -> TestResult {
    let types = r#"<types>
    <type name="Ticks" primitiveType="uint16" sinceVersion="3"/>
    <enum name="Side" encodingType="uint8" sinceVersion="3"><validValue name="Buy">0</validValue></enum>
    <set name="Flags" encodingType="uint8" sinceVersion="3"><choice name="live">0</choice></set>
    <composite name="Lot" sinceVersion="3"><type name="size" primitiveType="uint8"/></composite>
  </types>"#;
    let consumer = r#"<messageSchema package="user" id="2" version="1" byteOrder="littleEndian">
  <message name="Order" id="1"><field name="price" id="1" type="Price"/></message>
</messageSchema>"#;
    let mut refused = Vec::new();
    for (ty, version) in [("Ticks", 0), ("Side", 1), ("Flags", 1), ("Lot", 1)] {
        let price = format!(
            r#"<types><composite name="Price"><ref name="m" type="{ty}" sinceVersion="{version}"/></composite></types>"#
        );
        let common = parse(SchemaSource::xml(&schema(&format!("{types}{price}"), "")))?;
        if let Err(error) = parse(SchemaSource::xml(consumer).with_shared(&common)) {
            refused.push(format!("{ty}: {error}"));
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
    Ok(())
}

/// The same for a `char` constant, whose enum is also declared below it.
#[test]
fn a_char_value_ref_may_name_a_later_inline_enum() -> TestResult {
    let xml = schema(
        r#"<types>
    <composite name="Own">
      <type name="mark" primitiveType="char" presence="constant" valueRef="Tag.x"/>
      <enum name="Tag" encodingType="char"><validValue name="x">A</validValue></enum>
    </composite>
  </types>"#,
        r#"<message name="M" id="1"><field name="own" id="1" type="Own"/></message>"#,
    );
    let src = generate_inline(&xml, GenerationConfig::new("later_char"))?;
    compile_and_run(
        "later_char",
        &src,
        r#"
        let buf = [1u8, 0, 1, 0, 1, 0, 5, 0, b'A'];
        let dec = MDecoder::try_decode(&buf, 0)?;
        assert_eq!(dec.own_value().mark(), b'A');
        "#,
    );
    Ok(())
}
